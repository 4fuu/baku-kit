#!/usr/bin/env bash
# Static self-baked ambient occlusion first sample regression tests on Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. Needs python3, jq and ImageMagick
# 6-compatible `convert`. Covers target-only self-occlusion isolation (original
# target and unrelated neighbors hidden), fixed world distance/samples/seed,
# linear Non-Color output, strict interior value verification, reproducibility,
# open-face, concave-corner, near/far occlusion, front/back direction and
# same-shape world scaling controls, failure-safe output and reopen isolation.
#
# Environment:
#   BK_BA     path to Baku 0.7.5 ba executable
#   AO_KEEP   set to 1 to keep the temporary output directory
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

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bkao.XXXXXX")
RT="$WORK/rt"
SOURCE="$WORK/source"
DELIVERY="$WORK/delivery"
MOVED="$WORK/moved"
mkdir -p "$RT" "$SOURCE" "$DELIVERY/out" "$DELIVERY/out_fail" "$DELIVERY/out_reopen" "$WORK/cm/out" "$MOVED"
export BAKU_GPU=0

S_BUILD="bkao-build-$$"
S_MAIN="bkao-main-$$"
S_REOPEN="bkao-reopen-$$"
S_CM="bkao-cm-$$"
SESSIONS="$S_BUILD $S_MAIN $S_REOPEN $S_CM"

ba() { "$BA" --runtime-dir "$RT" "$@"; }
close_session() { ba --session "$1" session.shutdown >/dev/null 2>&1 || true; }
cleanup() {
  local s
  for s in $SESSIONS; do close_session "$s"; done
  if [[ "${AO_KEEP:-0}" == "1" ]]; then printf 'Kept test outputs: %s\n' "$WORK"; else rm -rf "$WORK"; fi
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

run_ao() {
  local session="$1" params="$2" out="$3" root="${4:-$DELIVERY}"
  run_script "$session" "$SCRIPT" "$params" "$out" "$root"
}
reset_empty() { ba --session "$1" session.reset --width 64 --height 64 >/dev/null; }
open_existing() { reset_empty "$1"; ba --session "$1" session.open --path "$2" >/dev/null; }

# ---------------------------------------------------------------------------
# 0. Build isolated source and delivery copies with AO edge-case fixtures
# ---------------------------------------------------------------------------
log "0. Build AO fixture and delivery copy"
cat > "$WORK/build.js" <<'JS'
function makeMat(name) {
  const mat = D.materials.new(name);
  mat.use_nodes = true;
  return mat;
}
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
function quad(cx, cy, cz, hx, hy, u0, u1, v0, v1) {
  const verts = [
    [cx - hx, cy - hy, cz], [cx + hx, cy - hy, cz],
    [cx + hx, cy + hy, cz], [cx - hx, cy + hy, cz]
  ];
  return {
    verts: verts,
    faces: [[0, 1, 2, 3]],
    uvs: [[u0, v0], [u1, v0], [u1, v1], [u0, v1]]
  };
}
const mat = makeMat("AoMat");

// Open face at station -8 with a close unrelated neighbor ceiling.
{
  const q = quad(-8, 0, 0, 1, 0.5, 0.125, 0.875, 0.125, 0.875);
  makeObject("AoOpen", "ao/open", q.verts, q.faces, q.uvs, mat);
  const n = quad(-8, 0, 0.4, 1, 0.5, 0.125, 0.875, 0.125, 0.875);
  makeObject("AoOpenNeighbor", "ao/open-neighbor", n.verts, n.faces, n.uvs, makeMat("AoNeighborMat"));
  // A neighbor hidden before the run must stay hidden after restore.
  const side = makeObject("AoInitiallyHidden", "ao/initially-hidden",
    [[-9, -0.2, 0.2], [-7, -0.2, 0.2], [-7, 0.2, 0.2], [-9, 0.2, 0.2]], [[0, 1, 2, 3]],
    [[0.125, 0.125], [0.875, 0.125], [0.875, 0.875], [0.125, 0.875]], mat);
  side.hide_render = true;
  side.hide_viewport = true;
}
// Open face control at station -4 without neighbors.
{
  const q = quad(-4, 0, 0, 1, 0.5, 0.125, 0.875, 0.125, 0.875);
  makeObject("AoOpenControl", "ao/open-control", q.verts, q.faces, q.uvs, mat);
}

// Concave corner: floor x [-1,1], y [0,2], z=0 and wall y=0, z [0,1].
// Floor UV [0.05,0.95]x[0.05,0.49]; wall UV [0.05,0.95]x[0.51,0.95].
function makeCorner(name, id, sx, sy, sz) {
  const verts = [
    [-sx, 0, 0], [sx, 0, 0], [sx, 2 * sy, 0], [-sx, 2 * sy, 0],
    [-sx, 0, 0], [sx, 0, 0], [sx, 0, sz], [-sx, 0, sz]
  ];
  const faces = [[0, 1, 2, 3], [4, 7, 6, 5]];
  const uvs = [
    [0.05, 0.05], [0.95, 0.05], [0.95, 0.49], [0.05, 0.49],
    [0.05, 0.51], [0.05, 0.95], [0.95, 0.95], [0.95, 0.51]
  ];
  return makeObject(name, id, verts, faces, uvs, mat);
}
makeCorner("AoCornerRef", "ao/corner-ref", 1, 1, 1);
const obj2 = makeCorner("AoCornerObject2Same", "ao/corner-obj2-same", 0.5, 0.5, 0.5);
obj2.scale = [2, 2, 2];
const parent = D.objects.new("AoParent2", null);
C.scene.collection.objects.link(parent);
parent.scale = [2, 2, 2];
const parent2 = makeCorner("AoCornerParent2Same", "ao/corner-parent2-same", 0.5, 0.5, 0.5);
parent2.parent = parent;
const parent2World2 = makeCorner("AoCornerParent2World2", "ao/corner-parent2-world2", 1, 1, 1);
parent2World2.parent = parent;
makeCorner("AoCornerWorld2", "ao/corner-world2", 1, 1, 1).scale = [2, 2, 2];

// Floor plus ceiling in the same target mesh for near/far AO distance control.
{
  const floor = quad(8, 0, 0, 1, 1, 0.1, 0.9, 0.1, 0.5);
  const ceil = quad(8, 0, 0.5, 1, 1, 0.1, 0.9, 0.55, 0.9);
  const verts = floor.verts.concat(ceil.verts);
  const faces = [[0, 1, 2, 3], [4, 5, 6, 7]];
  const uvs = floor.uvs.concat(ceil.uvs);
  makeObject("AoCeiling", "ao/ceiling", verts, faces, uvs, mat);
  const scale10 = makeObject("AoCeilingScale10", "ao/ceiling-scale10", verts, faces, uvs, mat);
  scale10.scale = [10, 10, 10];
}
// Floor plus coplanar-behind plane in the same target mesh for hemisphere direction.
{
  const floor = quad(16, 0, 0, 1, 1, 0.1, 0.9, 0.1, 0.5);
  const below = quad(16, 0, -0.5, 1, 1, 0.1, 0.9, 0.55, 0.9);
  const verts = floor.verts.concat(below.verts);
  const faces = [[0, 1, 2, 3], [4, 5, 6, 7]];
  const uvs = floor.uvs.concat(below.uvs);
  makeObject("AoBelow", "ao/below", verts, faces, uvs, mat);
}

// Failure fixtures.
{
  const q = quad(24, 0, 0, 1, 0.5, 0.125, 0.875, 0.125, 0.875);
  const smooth = makeObject("AoFailSmooth", "ao/fail-smooth", q.verts, q.faces, q.uvs, mat);
  for (let i = 0; i < smooth.data.polygons.length; i++) smooth.data.polygons[i].use_smooth = true;
  const shape = makeObject("AoFailShape", "ao/fail-shape", q.verts, q.faces, q.uvs, mat);
  shape.shape_key_add({ name: "Basis" });
  shape.shape_key_add({ name: "Fold" });
  const mod = makeObject("AoFailMod", "ao/fail-mod", q.verts, q.faces, q.uvs, mat);
  mod.modifiers.new("Subdivision", "SUBSURF");
  const verts = [
    [-1, -0.5, 0], [0, -0.5, 0], [0, 0.5, 0], [-1, 0.5, 0],
    [0, -0.5, 0], [1, -0.5, 0], [1, 0.5, 0], [0, 0.5, 0]
  ].map((p) => [p[0] + 28, p[1], p[2]]);
  const uvs = [
    [0.05, 0.1], [0.60, 0.1], [0.60, 0.9], [0.05, 0.9],
    [0.40, 0.1], [0.95, 0.1], [0.95, 0.9], [0.40, 0.9]
  ];
  makeObject("AoFailOverlap", "ao/fail-overlap", verts, [[0, 1, 2, 3], [4, 5, 6, 7]], uvs, mat);
}

if (!C.scene.world) C.scene.world = D.worlds.new("AoWorld");
C.scene.world.light_settings.distance = 3.25;
try { C.scene.world.light_settings.ao_factor = 0.75; } catch (err) {}
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
C.scene.render.engine = "BLENDER_EEVEE";
C.scene.cycles.device = "CPU";
C.scene.cycles.samples = 37;
C.scene.cycles.seed = 11;
C.scene.cycles.use_denoising = true;
try { C.scene.cycles.use_adaptive_sampling = true; } catch (err) {}
for (const ob of C.scene.objects) ob.select_set(false);
const open = D.objects.get("AoOpen");
const corner = D.objects.get("AoCornerRef");
open.select_set(true);
corner.select_set(true);
C.view_layer.objects.active = corner;
C.view_layer.update();
bpy.ops.wm.save_as_mainfile({ filepath: params.root + "/ao_source.blend" });
return { ok: true, objects: Array.from(C.scene.objects, (o) => o.name) };
JS

reset_empty "$S_BUILD"
run_script "$S_BUILD" "$WORK/build.js" "{\"root\":\"$SOURCE\"}" "$WORK/build.json"
close_session "$S_BUILD"
cp "$SOURCE/ao_source.blend" "$DELIVERY/ao_delivery.blend"
chmod u+w "$DELIVERY/ao_delivery.blend" "$SOURCE/ao_source.blend"
sha256sum "$SOURCE/ao_source.blend" > "$WORK/source.sha256"
sha256sum "$DELIVERY/ao_delivery.blend" > "$WORK/delivery.sha256"

cat > "$WORK/probe.js" <<'JS'
function nums(arr) { return Array.from(arr || [], (v) => typeof v === "number" ? Math.round(v * 1e6) / 1e6 : v); }
const objects = Array.from(D.objects, (ob) => ({
  name: ob.name, type: ob.type, parent: ob.parent ? ob.parent.name : null,
  bk_id: (() => { try { return ob["bk_id"] || null; } catch (e) { return null; } })(),
  hide_render: (() => { try { return !!ob.hide_render; } catch (e) { return null; } })(),
  hide_viewport: (() => { try { return !!ob.hide_viewport; } catch (e) { return null; } })(),
  loc: nums(ob.location), rot: nums(ob.rotation_euler), scale: nums(ob.scale),
  materials: Array.from(ob.material_slots || [], (s) => s.material ? s.material.name : null),
  modifiers: Array.from(ob.modifiers || [], (m) => ({ name: m.name, type: m.type })),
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
  name: mat.name, users: mat.users,
  nodes: mat.use_nodes && mat.node_tree ? Array.from(mat.node_tree.nodes, (n) => ({ name: n.name, type: n.bl_idname })).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0) : []
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const images = Array.from(D.images, (im) => ({
  name: im.name, users: im.users, packed: !!im.packed_file,
  colorspace: im.colorspace_settings.name, size: [im.size[0], im.size[1]]
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const worlds = Array.from(D.worlds, (w) => ({ name: w.name, users: w.users })).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const worldInfo = (() => {
  try {
    if (!C.scene.world) return null;
    return {
      name: C.scene.world.name,
      ao_distance: C.scene.world.light_settings.distance,
      ao_factor: C.scene.world.light_settings.ao_factor
    };
  } catch (e) { return { error: String(e) }; }
})();
return {
  objects, meshes, materials, images, worlds, world: worldInfo,
  unit_settings: { system: C.scene.unit_settings.system, scale_length: C.scene.unit_settings.scale_length },
  active: C.view_layer.objects.active ? C.view_layer.objects.active.name : null,
  selected: Array.from(C.scene.objects).filter((o) => o.select_get()).map((o) => o.name).sort(),
  engine: C.scene.render.engine, device: C.scene.cycles.device,
  samples: C.scene.cycles.samples, seed: C.scene.cycles.seed,
  adaptive: (() => { try { return !!C.scene.cycles.use_adaptive_sampling; } catch (e) { return null; } })(),
  denoise: (() => { try { return !!C.scene.cycles.use_denoising; } catch (e) { return null; } })()
};
JS

# ---------------------------------------------------------------------------
# 1. Success controls, isolation, distance, scaling and reproducibility
# ---------------------------------------------------------------------------
log "1. AO open face, corner, near/far, below, scaling and reproducibility runs"
open_existing "$S_MAIN" "$DELIVERY/ao_delivery.blend"
run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_before.json"
BASE='"target_uv":"BakeUV","resolution":96,"margin_px":0,"encoding":"noncolor","samples":16,"seed":7'
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out/open.png\",\"distance\":1.0,$BASE}" "$WORK/open.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open-control\",\"output\":\"$DELIVERY/out/open_control.png\",\"distance\":1.0,$BASE}" "$WORK/open_control.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out/open_margin2.png\",\"distance\":1.0,\"target_uv\":\"BakeUV\",\"resolution\":96,\"margin_px\":2,\"encoding\":\"noncolor\",\"samples\":16,\"seed\":7}" "$WORK/open_margin2.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/corner-ref\",\"output\":\"$DELIVERY/out/corner_ref.png\",\"distance\":1.0,$BASE}" "$WORK/corner_ref.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/corner-ref\",\"output\":\"$DELIVERY/out/corner_ref_repeat.png\",\"distance\":1.0,$BASE}" "$WORK/corner_ref_repeat.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/corner-ref\",\"output\":\"$DELIVERY/out/corner_d05.png\",\"distance\":0.5,$BASE}" "$WORK/corner_d05.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/corner-obj2-same\",\"output\":\"$DELIVERY/out/corner_obj2_same.png\",\"distance\":1.0,$BASE}" "$WORK/corner_obj2_same.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/corner-parent2-same\",\"output\":\"$DELIVERY/out/corner_parent2_same.png\",\"distance\":1.0,$BASE}" "$WORK/corner_parent2_same.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/corner-world2\",\"output\":\"$DELIVERY/out/corner_world2_d2.png\",\"distance\":2.0,$BASE}" "$WORK/corner_world2_d2.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/corner-world2\",\"output\":\"$DELIVERY/out/corner_world2_d1.png\",\"distance\":1.0,$BASE}" "$WORK/corner_world2_d1.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/ceiling\",\"output\":\"$DELIVERY/out/ceiling_d1.png\",\"distance\":1.0,$BASE}" "$WORK/ceiling_d1.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/ceiling\",\"output\":\"$DELIVERY/out/ceiling_d02.png\",\"distance\":0.2,$BASE}" "$WORK/ceiling_d02.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/below\",\"output\":\"$DELIVERY/out/below_d1.png\",\"distance\":1.0,$BASE}" "$WORK/below_d1.json"

# ---------------------------------------------------------------------------
# 2. Failure controls: pre-write failures keep ok:false changed:false
# ---------------------------------------------------------------------------
log "2. AO option, preflight and output failure controls"
printf 'SENTINEL-AO-PNG' > "$DELIVERY/out_fail/sentinel.png"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out_fail/missing_distance.png\",$BASE}" "$WORK/missing_distance.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out_fail/distance0.png\",\"distance\":0,$BASE}" "$WORK/distance0.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out_fail/samples0.png\",\"distance\":1.0,\"target_uv\":\"BakeUV\",\"resolution\":96,\"margin_px\":0,\"encoding\":\"noncolor\",\"samples\":0,\"seed\":7}" "$WORK/samples0.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out_fail/seed_negative.png\",\"distance\":1.0,\"target_uv\":\"BakeUV\",\"resolution\":96,\"margin_px\":0,\"encoding\":\"noncolor\",\"samples\":16,\"seed\":-1}" "$WORK/seed_negative.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out_fail/bad_encoding.png\",\"distance\":1.0,\"target_uv\":\"BakeUV\",\"resolution\":96,\"margin_px\":0,\"encoding\":\"srgb\",\"samples\":16,\"seed\":7}" "$WORK/bad_encoding.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out_fail/unknown_key.png\",\"distance\":1.0,\"target_uv\":\"BakeUV\",\"resolution\":96,\"margin_px\":0,\"encoding\":\"noncolor\",\"samples\":16,\"seed\":7,\"source_part\":\"ao/open\"}" "$WORK/unknown_key.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/missing\",\"output\":\"$DELIVERY/out_fail/missing_target.png\",\"distance\":1.0,$BASE}" "$WORK/missing_target.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/fail-smooth\",\"output\":\"$DELIVERY/out_fail/smooth.png\",\"distance\":1.0,$BASE}" "$WORK/smooth.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/fail-shape\",\"output\":\"$DELIVERY/out_fail/shape.png\",\"distance\":1.0,$BASE}" "$WORK/shape.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/fail-mod\",\"output\":\"$DELIVERY/out_fail/mod.png\",\"distance\":1.0,$BASE}" "$WORK/mod.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/fail-overlap\",\"output\":\"$DELIVERY/out_fail/overlap.png\",\"distance\":1.0,$BASE}" "$WORK/overlap.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/out_fail/sentinel.png\",\"distance\":1.0,$BASE}" "$WORK/output_exists.json"
run_ao "$S_MAIN" "{\"op\":\"ao\",\"part\":\"ao/open\",\"output\":\"$DELIVERY/../outside.png\",\"distance\":1.0,$BASE}" "$WORK/outside_root.json"
run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_after.json"
close_session "$S_MAIN"

# ---------------------------------------------------------------------------
# 3. Independent external decode, region stats and scaling comparisons
# ---------------------------------------------------------------------------
log "3. Independent decode: open face, corner regions, distance and scaling"
python3 - "$WORK" "$DELIVERY" "$MOVED" "$CONVERT" <<'PY'
import json, os, subprocess, sys
w, delivery, moved, convert = sys.argv[1:5]
R = 96
def load(name): return json.load(open(os.path.join(w, name + ".json.result")))
def decode(path): return subprocess.run([convert, path, "-depth", "8", "rgba:-"], check=True, capture_output=True).stdout
def pixel(raw, i, j):
    o = ((R - 1 - j) * R + i) * 4
    return tuple(raw[o:o + 4])
def region(raw, u0, u1, v0, v1):
    vals = []
    for j in range(R):
        v = (j + 0.5) / R
        if v < v0 or v > v1: continue
        for i in range(R):
            u = (i + 0.5) / R
            if u < u0 or u > u1: continue
            r, g, b, a = pixel(raw, i, j)
            assert a == 255, (i, j, r, g, b, a)
            assert r == g == b, ("AO must be grayscale replicated in linear Non-Color", i, j, r, g, b)
            vals.append(r / 255.0)
    assert vals, (u0, u1, v0, v1)
    return {"count": len(vals), "mean": sum(vals) / len(vals), "min": min(vals), "max": max(vals)}

def check_success(name, part, distance, samples=16, seed=7, margin=0, meters_per_bu=1.0, scene_system="METRIC", scene_scale=1.0):
    r = load(name)
    assert r["ok"] is True and r["changed"] is False and r["read_only"] is False, (name, r.get("error"))
    assert r["generator"] == "baku-kit/ao" and r["schema"] == 1 and r["operation"] == "ao", name
    assert r["params"]["op"] == "ao" and r["params"]["part"] == part
    assert r["params"]["distance"] == distance and r["params"]["samples"] == samples and r["params"]["seed"] == seed
    assert r["params"]["encoding"] == "noncolor" and r["params"]["margin_px"] == margin
    rep = r["report"]
    assert rep["checks"]["all_ok"] is True, (name, rep["checks"])
    assert rep["checks"]["ao_values_valid"] is True and rep["checks"]["ao_encoding_valid"] is True
    ao = rep["ao"]
    expected_bu = distance / meters_per_bu
    sunits = ao["scene_units"]
    assert sunits["system"] == scene_system and abs(sunits["scale_length"] - scene_scale) < 1e-15, sunits
    assert abs(sunits["meters_per_bu"] - meters_per_bu) < 1e-15, sunits
    assert ao["mode"] == "static_self_bake" and ao["distance_m"] == distance
    assert abs(ao["distance_world_bu"] - expected_bu) < 1e-9, ao
    assert abs(r["derived"]["ao"]["distance_world_bu"] - expected_bu) < 1e-9
    assert abs(r["derived"]["bake"]["distance_world_bu"] - expected_bu) < 1e-9
    assert r["derived"]["bake"]["scene_meters_per_bu"] == meters_per_bu
    oc = ao["occlusion_set"]
    assert oc["only_target_occludes"] is True and oc["temporary_target_only"] is True
    assert oc["higher_low_source_used"] is False and oc["unrelated_neighbors_used"] is False
    assert oc["original_target_isolated"] is True and oc["all_other_scene_objects_isolated"] is True
    assert oc["visible_render_objects"] == ["BK_AoTargetTemp"], oc["visible_render_objects"]
    assert oc["baked_objects"] == ["BK_AoTargetTemp"] and oc["selected_objects"] == ["BK_AoTargetTemp"], oc
    assert oc["isolated_object_count"] == len(oc["isolated_objects"]), oc
    assert "BK_AoTargetTemp" not in oc["isolated_objects"] and "BK_AoTargetTemp" not in r["part"]["name"]
    sm = ao["sampling"]
    assert sm["engine"] == "CYCLES" and sm["device"] == "CPU" and sm["bake_type"] == "AO"
    assert sm["samples"] == samples and sm["seed"] == seed
    assert sm["adaptive_sampling"] is False and sm["denoising"] is False and sm["animated_seed"] is False
    assert sm["ao_factor"] == 1 and sm["ao_distance_m"] == distance
    assert abs(sm["ao_distance_world_bu"] - expected_bu) < 1e-9
    enc = ao["encoding"]
    assert enc["color_space"] == "Non-Color" and "linear" in enc["value"]
    assert enc["bit_depth"] == 8 and enc["alpha"] == "opaque 255" and enc["clamp_linear_0_1"] is True
    sp = enc["strict_interior_priority"]
    assert sp["passed"] is True and sp["encoded_recheck_mismatches"] == 0 and "alpha <= 0.5" in sp["rule"]
    v = ao["verification"]
    assert v["passed"] is True and v["mismatch_count"] == 0
    assert v["strict_interior_expected"] == v["strict_interior_checked"] == rep["checks"]["strict_interior_checked"]
    assert v["finite_count"] == v["in_range_count"] == v["channel_consistent_count"] == v["strict_interior_checked"]
    assert sp["checked_strict_centers"] == v["strict_interior_checked"] > 0
    assert v["linear_min"] <= v["linear_mean"] <= v["linear_max"] and 0 <= v["linear_min"] <= v["linear_max"] <= 1
    occ = ao["occupancy"]
    assert occ["used_for_ao_values"] is False and ao["alpha_evidence"]["used_for_ao_values"] is False
    assert occ["all_expected_cells_have_alpha"] is True
    assert occ["expected_pixels"] == occ["actual_hit_pixels"] > 0
    assert occ["strict_center_pixels"] == v["strict_interior_expected"]
    assert "boundary_hit_pixels" in occ and occ["boundary_hit_pixels"] >= 0
    repro = ao["reproducibility"]
    assert repro["fixed_distance_m"] == distance and abs(repro["fixed_distance_world_bu"] - expected_bu) < 1e-9
    assert abs(repro["fixed_scene_meters_per_bu"] - meters_per_bu) < 1e-15
    assert repro["fixed_samples"] == samples and repro["fixed_seed"] == seed
    assert repro["linear_tolerance"] == 0.004 and repro["byte_tolerance"] == 1
    return r, ao

# Open face with a close unrelated neighbor: must remain unoccluded.
open_r, open_ao = check_success("open", "ao/open", 1.0)
ctl_r, ctl_ao = check_success("open_control", "ao/open-control", 1.0)
assert "AoOpen" in open_ao["occlusion_set"]["isolated_objects"]
assert "AoOpenNeighbor" in open_ao["occlusion_set"]["isolated_objects"]
assert "AoInitiallyHidden" in open_ao["occlusion_set"]["isolated_objects"]
assert open_ao["occlusion_set"]["isolated_object_count"] == ctl_ao["occlusion_set"]["isolated_object_count"]
margin_r, _ = check_success("open_margin2", "ao/open", 1.0, margin=2)
def assert_linear_range(name, raw):
    v = load(name)["report"]["ao"]["verification"]
    bytes_all = [raw[k] for k in range(0, len(raw), 4)]
    assert abs(min(bytes_all) - round(v["linear_min"] * 255)) <= 1, (name, min(bytes_all), v["linear_min"])
    assert abs(max(bytes_all) - round(v["linear_max"] * 255)) <= 1, (name, max(bytes_all), v["linear_max"])
    assert "none" in load(name)["report"]["ao"]["encoding"]["transfer"]

raw_open = decode(os.path.join(delivery, "out", "open.png"))
raw_ctl = decode(os.path.join(delivery, "out", "open_control.png"))
raw_m2 = decode(os.path.join(delivery, "out", "open_margin2.png"))
assert_linear_range("open", raw_open)
assert all(pixel(raw_open, i, j)[3] == 255 for j in range(R) for i in range(R))
assert pixel(raw_open, 0, 0) == (255, 255, 255, 255), "outside-UV background should be opaque white"
op = region(raw_open, 0.2, 0.8, 0.2, 0.8)
ctl_op = region(raw_ctl, 0.2, 0.8, 0.2, 0.8)
assert op == ctl_op, "unrelated neighbor/control changed open-face AO region"
assert op["count"] > 3000 and op["mean"] > 0.995 and op["min"] > 0.98, op
assert margin_r["report"]["ao"]["occupancy"]["all_expected_cells_have_alpha"] is True
assert margin_r["report"]["ao"]["verification"]["strict_interior_checked"] == open_ao["verification"]["strict_interior_checked"]
assert region(raw_m2, 0.2, 0.8, 0.2, 0.8)["mean"] > 0.995

# Concave corner: near-wall floor dark, mid brighter, far unoccluded;
# wall near the floor darker than its upper region.
ref_r, ref_ao = check_success("corner_ref", "ao/corner-ref", 1.0)
raw_ref = decode(os.path.join(delivery, "out", "corner_ref.png"))
raw_repeat = decode(os.path.join(delivery, "out", "corner_ref_repeat.png"))
assert_linear_range("corner_ref", raw_ref)
assert raw_ref == raw_repeat, "same params/samples/seed did not reproduce identical AO bytes"
tol_bytes = ref_r["report"]["ao"]["reproducibility"]["byte_tolerance"]
assert tol_bytes == 1
assert max(abs(a - b) for a, b in zip(raw_ref, raw_repeat)) <= tol_bytes

# Floor mapping: v = 0.05 + (y/2)*0.44 for y in [0,2]; wall v = 0.51 + z*0.44.
floor_near = region(raw_ref, 0.2, 0.8, 0.05 + (0.05 / 2) * 0.44, 0.05 + (0.35 / 2) * 0.44)
floor_mid = region(raw_ref, 0.2, 0.8, 0.05 + (0.60 / 2) * 0.44, 0.05 + (1.00 / 2) * 0.44)
floor_far = region(raw_ref, 0.2, 0.8, 0.05 + (1.30 / 2) * 0.44, 0.05 + (1.90 / 2) * 0.44)
wall_near = region(raw_ref, 0.2, 0.8, 0.51 + 0.05 * 0.44, 0.51 + 0.30 * 0.44)
wall_upper = region(raw_ref, 0.2, 0.8, 0.51 + 0.60 * 0.44, 0.51 + 0.95 * 0.44)
assert floor_near["count"] > 100 and floor_mid["count"] > 150 and floor_far["count"] > 200, (floor_near, floor_mid, floor_far)
assert floor_near["mean"] < 0.85, floor_near
assert floor_mid["mean"] > floor_near["mean"] + 0.08, (floor_near, floor_mid)
assert floor_far["mean"] > 0.98 and floor_mid["mean"] > floor_far["mean"] - 0.2, (floor_mid, floor_far)
assert wall_near["mean"] < wall_upper["mean"] - 0.02, (wall_near, wall_upper)
assert wall_upper["mean"] > 0.85, wall_upper
# The outer strict floor and wall region means must match the reported
# full-strict-center pre-save linear range/mean envelope.
assert ref_ao["verification"]["linear_min"] <= floor_near["mean"] <= ref_ao["verification"]["linear_max"]
# Reproducibility external tolerance in linear units (byte tolerance / 255).
max_repro_linear = max(abs(a - b) for a, b in zip(raw_ref, raw_repeat)) / 255.0
assert max_repro_linear <= ref_r["report"]["ao"]["reproducibility"]["linear_tolerance"]

# Distance control: same corner with distance 0.5 is brighter near the wall.
d05_r, _ = check_success("corner_d05", "ao/corner-ref", 0.5)
raw_d05 = decode(os.path.join(delivery, "out", "corner_d05.png"))
floor_near_d05 = region(raw_d05, 0.2, 0.8, 0.05 + (0.05 / 2) * 0.44, 0.05 + (0.35 / 2) * 0.44)
assert floor_near_d05["mean"] > floor_near["mean"] + 0.05, (floor_near, floor_near_d05)
assert raw_d05 != raw_ref

# Same-shape world scaling: object2x same world and parent2x same world match
# the reference; world2x with distance2x matches reference (world distance);
# world2x with distance1x matches 1x with distance0.5x.
for name, dist in [("corner_obj2_same", 1.0), ("corner_parent2_same", 1.0), ("corner_world2_d2", 2.0)]:
    check_success(name, "ao/corner-obj2-same" if "obj2" in name else ("ao/corner-parent2-same" if "parent2" in name else "ao/corner-world2"), dist)
    raw_x = decode(os.path.join(delivery, "out", name + ".png"))
    assert raw_x == raw_ref, (name, "same-shape world scaling must match reference bytes")
w2d1_r, _ = check_success("corner_world2_d1", "ao/corner-world2", 1.0)
raw_w2d1 = decode(os.path.join(delivery, "out", "corner_world2_d1.png"))
assert raw_w2d1 == raw_d05, "2x world shape with 1x distance must equal 1x shape with 0.5x distance"
assert raw_w2d1 != raw_ref

# Near/far occlusion: ceiling in same mesh at z=0.5 occludes with distance 1
# and is beyond the distance cutoff at 0.2.
ceil_d1_r, _ = check_success("ceiling_d1", "ao/ceiling", 1.0)
ceil_d02_r, _ = check_success("ceiling_d02", "ao/ceiling", 0.2)
raw_c1 = decode(os.path.join(delivery, "out", "ceiling_d1.png"))
raw_c02 = decode(os.path.join(delivery, "out", "ceiling_d02.png"))
assert_linear_range("ceiling_d1", raw_c1)
assert_linear_range("ceiling_d02", raw_c02)
c1 = region(raw_c1, 0.2, 0.8, 0.15, 0.45)
c02 = region(raw_c02, 0.2, 0.8, 0.15, 0.45)
assert c1["count"] > 500 and c1["mean"] < 0.70, c1
assert c02["mean"] > 0.98 and c02["mean"] - c1["mean"] > 0.25, (c1, c02)

# Hemisphere direction: floor with another plane behind/below within distance
# stays unoccluded because AO rays go to the front hemisphere only.
below_r, _ = check_success("below_d1", "ao/below", 1.0)
raw_below = decode(os.path.join(delivery, "out", "below_d1.png"))
assert_linear_range("below_d1", raw_below)
bl = region(raw_below, 0.2, 0.8, 0.15, 0.45)
assert bl["count"] > 500 and bl["mean"] > 0.995 and bl["min"] > 0.98, bl

# Failure controls must return ok:false changed:false before writing.
def expect_error(name, code):
    r = load(name)
    assert r["ok"] is False and r["changed"] is False, (name, r)
    assert r["error"]["code"] == code, (name, r["error"])
    return r
for name in ["missing_distance", "distance0", "samples0", "seed_negative", "bad_encoding"]:
    expect_error(name, "INVALID_OPTION")
expect_error("unknown_key", "INVALID_PARAMS")
expect_error("missing_target", "TARGET_NOT_FOUND")
expect_error("smooth", "UNSUPPORTED_SHADING")
expect_error("shape", "UNSUPPORTED_SHAPE_KEYS")
expect_error("mod", "UNSUPPORTED_MODIFIER")
expect_error("overlap", "UV_OVERLAP")
expect_error("outside_root", "OUTPUT_UNCHECKABLE")
oe = expect_error("output_exists", "OUTPUT_EXISTS")
assert oe["error"]["details"]["phase"] == "preflight", oe["error"]["details"]
assert open(os.path.join(delivery, "out_fail", "sentinel.png"), "rb").read() == b"SENTINEL-AO-PNG"
for name in ["missing_distance", "distance0", "samples0", "seed_negative", "bad_encoding", "unknown_key", "missing_target", "smooth", "shape", "mod", "overlap"]:
    assert not os.path.exists(os.path.join(delivery, "out_fail", name + ".png")), name
assert not os.path.exists(os.path.join(delivery, "..", "outside.png"))

# Move outputs out before reopen so delivery contains only the unchanged blend.
for fn in os.listdir(os.path.join(delivery, "out")):
    os.replace(os.path.join(delivery, "out", fn), os.path.join(moved, fn))
assert os.listdir(os.path.join(delivery, "out")) == []
print("ok: external AO decode regions, isolation, near/far distance, hemisphere direction and same-shape scaling verified")
PY

# ---------------------------------------------------------------------------
# 4. Reopen reproducibility, snapshot restore and source/delivery hashes
# ---------------------------------------------------------------------------
log "4. Reopen reproducibility and snapshot restore checks"
open_existing "$S_REOPEN" "$DELIVERY/ao_delivery.blend"
run_script "$S_REOPEN" "$WORK/probe.js" "{}" "$WORK/probe_reopen_before.json"
run_ao "$S_REOPEN" "{\"op\":\"ao\",\"part\":\"ao/corner-ref\",\"output\":\"$DELIVERY/out_reopen/corner_ref_reopen.png\",\"distance\":1.0,$BASE}" "$WORK/corner_ref_reopen.json"
run_script "$S_REOPEN" "$WORK/probe.js" "{}" "$WORK/probe_reopen_after.json"
close_session "$S_REOPEN"

python3 - "$WORK" "$DELIVERY" "$MOVED" "$CONVERT" <<'PY'
import json, os, subprocess, sys
w, delivery, moved, convert = sys.argv[1:5]
def load(name): return json.load(open(os.path.join(w, name + ".json.result")))
def decode(path): return subprocess.run([convert, path, "-depth", "8", "rgba:-"], check=True, capture_output=True).stdout
before = load("probe_before")
after = load("probe_after")
assert before == after, "AO script changed or left residue in the live scene"
reopen_before = load("probe_reopen_before")
reopen_after = load("probe_reopen_after")
assert reopen_before == reopen_after, "AO script changed or left residue after reopen"
assert reopen_before["objects"] == before["objects"], "reopened objects differ"
assert reopen_before["meshes"] == before["meshes"], "reopened meshes differ"
assert reopen_before["materials"] == before["materials"], "reopened materials differ"
assert reopen_before["images"] == before["images"], "reopened images differ"
assert reopen_before["worlds"] == before["worlds"], "reopened worlds differ"
assert reopen_before["world"] == before["world"], "reopened world AO settings differ"
assert before["world"]["ao_distance"] == 3.25 and before["world"]["ao_factor"] == 0.75, before["world"]
assert before["samples"] == 37 and before["seed"] == 11 and before["adaptive"] is True and before["denoise"] is True, before
assert not any(n.startswith("BK_") for n in [x["name"] for x in reopen_before["objects"] + reopen_before["meshes"] + reopen_before["materials"] + reopen_before["images"]])
assert not any(i["packed"] for i in reopen_before["images"])
assert before["selected"] == ["AoCornerRef", "AoOpen"] and before["active"] == "AoCornerRef", before
# Initially hidden object flags restored.
hidden = [o for o in reopen_before["objects"] if o["name"] == "AoInitiallyHidden"][0]
assert hidden["hide_render"] is True and hidden["hide_viewport"] is True, hidden
# Reopen bake reproduces the reference corner bytes.
ref = decode(os.path.join(moved, "corner_ref.png"))
reopen = decode(os.path.join(delivery, "out_reopen", "corner_ref_reopen.png"))
assert ref == reopen, "reopened delivery AO bake did not reproduce reference bytes"
r = load("corner_ref_reopen")
assert r["ok"] is True and r["report"]["checks"]["all_ok"] is True
assert r["report"]["ao"]["occlusion_set"]["visible_render_objects"] == ["BK_AoTargetTemp"]
os.replace(os.path.join(delivery, "out_reopen", "corner_ref_reopen.png"), os.path.join(moved, "corner_ref_reopen.png"))
assert os.listdir(os.path.join(delivery, "out_reopen")) == []
print("ok: reopened delivery reproduces AO bytes and scene state/restore is unchanged")
PY

# ---------------------------------------------------------------------------
# 5. METRIC unit conversion and parent/object scale overlay
# ---------------------------------------------------------------------------
log "5. METRIC 0.01/0.1 scene AO distance conversion and scale overlay"
cat > "$WORK/set_cm.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = params.scale;
C.view_layer.update();
return { unit_settings: { system: C.scene.unit_settings.system, scale_length: C.scene.unit_settings.scale_length } };
JS
cp "$DELIVERY/ao_delivery.blend" "$WORK/cm/ao_cm_delivery.blend"
chmod u+w "$WORK/cm/ao_cm_delivery.blend"
open_existing "$S_CM" "$WORK/cm/ao_cm_delivery.blend"
run_script "$S_CM" "$WORK/set_cm.js" "{\"scale\":0.01}" "$WORK/cm/set_cm.json"
run_script "$S_CM" "$WORK/probe.js" "{}" "$WORK/probe_cm_before.json"
run_ao "$S_CM" "{\"op\":\"ao\",\"part\":\"ao/ceiling\",\"output\":\"$WORK/cm/out/ceiling_cm.png\",\"distance\":0.01,$BASE}" "$WORK/cm/ceiling_cm.json" "$WORK/cm"
run_ao "$S_CM" "{\"op\":\"ao\",\"part\":\"ao/corner-parent2-same\",\"output\":\"$WORK/cm/out/corner_parent2_same_cm.png\",\"distance\":0.01,$BASE}" "$WORK/cm/corner_parent2_same_cm.json" "$WORK/cm"
run_ao "$S_CM" "{\"op\":\"ao\",\"part\":\"ao/corner-parent2-world2\",\"output\":\"$WORK/cm/out/corner_parent2_world2_cm.png\",\"distance\":0.02,$BASE}" "$WORK/cm/corner_parent2_world2_cm.json" "$WORK/cm"
run_script "$S_CM" "$WORK/probe.js" "{}" "$WORK/probe_cm_after.json"
run_script "$S_CM" "$WORK/set_cm.js" "{\"scale\":0.1}" "$WORK/cm/set_scale01.json"
run_script "$S_CM" "$WORK/probe.js" "{}" "$WORK/probe_cm01_before.json"
run_ao "$S_CM" "{\"op\":\"ao\",\"part\":\"ao/ceiling\",\"output\":\"$WORK/cm/out/ceiling_scale01_cm.png\",\"distance\":0.1,$BASE}" "$WORK/cm/ceiling_scale01_cm.json" "$WORK/cm"
run_ao "$S_CM" "{\"op\":\"ao\",\"part\":\"ao/ceiling-scale10\",\"output\":\"$WORK/cm/out/ceiling_scale10_cm.png\",\"distance\":1.0,$BASE}" "$WORK/cm/ceiling_scale10_cm.json" "$WORK/cm"
run_script "$S_CM" "$WORK/probe.js" "{}" "$WORK/probe_cm01_after.json"
close_session "$S_CM"

python3 - "$WORK" "$MOVED" "$CONVERT" <<'PY'
import json, os, subprocess, sys
w, moved, convert = sys.argv[1:4]
def load(name): return json.load(open(os.path.join(w, name + ".json.result")))
def decode(path): return subprocess.run([convert, path, "-depth", "8", "rgba:-"], check=True, capture_output=True).stdout
cm_units = load("cm/set_cm")["unit_settings"]
assert cm_units["system"] == "METRIC" and abs(cm_units["scale_length"] - 0.01) < 1e-7, cm_units
before = load("probe_cm_before")
after = load("probe_cm_after")
assert before == after, "AO script changed centimetre-scene state or left residue"
assert before["unit_settings"]["system"] == "METRIC" and abs(before["unit_settings"]["scale_length"] - 0.01) < 1e-7, before["unit_settings"]
scale01_units = load("cm/set_scale01")["unit_settings"]
assert scale01_units["system"] == "METRIC" and abs(scale01_units["scale_length"] - 0.1) < 1e-7, scale01_units
before01 = load("probe_cm01_before")
after01 = load("probe_cm01_after")
assert before01 == after01, "AO script changed 0.1 m/BU scene state or left residue"
assert before01["unit_settings"]["system"] == "METRIC" and abs(before01["unit_settings"]["scale_length"] - 0.1) < 1e-7, before01["unit_settings"]

def check_cm(name, part, distance, target_scale, mpb_value=0.01):
    r = load("cm/" + name)
    assert r["ok"] is True and r["changed"] is False and r["report"]["checks"]["all_ok"] is True, (name, r.get("error"))
    assert r["part"]["id"] == part and r["params"]["distance"] == distance
    ao = r["report"]["ao"]
    assert ao["scene_units"]["system"] == "METRIC"
    assert abs(ao["scene_units"]["scale_length"] - mpb_value) < 1e-7
    mpb = ao["scene_units"]["meters_per_bu"]
    assert abs(mpb - mpb_value) < 1e-7
    expected_bu = distance / mpb
    assert ao["distance_m"] == distance
    assert abs(ao["distance_world_bu"] - expected_bu) < 1e-9, (name, ao["distance_world_bu"], expected_bu)
    assert abs(r["report"]["target_effective_world_uniform_scale"] - target_scale) < 1e-12
    assert abs(ao["sampling"]["ao_distance_m"] - distance) < 1e-15
    assert abs(ao["sampling"]["ao_distance_world_bu"] - expected_bu) < 1e-9
    assert abs(ao["reproducibility"]["fixed_distance_world_bu"] - expected_bu) < 1e-9
    assert abs(r["derived"]["ao"]["distance_world_bu"] - expected_bu) < 1e-9
    assert abs(r["derived"]["bake"]["distance_world_bu"] - expected_bu) < 1e-9
    assert abs(r["derived"]["bake"]["scene_meters_per_bu"] - mpb) < 1e-15
    return r

# 0.01 m at 0.01 m/BU is 1 world BU: must match the 1 m/BU distance=1 image.
check_cm("ceiling_cm", "ao/ceiling", 0.01, 1.0)
assert decode(os.path.join(w, "cm", "out", "ceiling_cm.png")) == decode(os.path.join(moved, "ceiling_d1.png"))
# Parent scale 2 with local half geometry keeps world shape; distance 0.01 m is still 1 BU.
check_cm("corner_parent2_same_cm", "ao/corner-parent2-same", 0.01, 2.0)
assert decode(os.path.join(w, "cm", "out", "corner_parent2_same_cm.png")) == decode(os.path.join(moved, "corner_ref.png"))
# Parent scale 2 with full local geometry doubles world geometry; 0.02 m is 2 BU.
check_cm("corner_parent2_world2_cm", "ao/corner-parent2-world2", 0.02, 2.0)
assert decode(os.path.join(w, "cm", "out", "corner_parent2_world2_cm.png")) == decode(os.path.join(moved, "corner_ref.png"))
# Artifact v17 physical-scale rows at 0.1 m/BU: object scale 1 with 0.1 m
# and object scale 10 with 1.0 m both convert to 1 and 10 BU, matching the
# same normalized 0.5-gap / 1-BU reference image.
check_cm("ceiling_scale01_cm", "ao/ceiling", 0.1, 1.0, mpb_value=0.1)
assert decode(os.path.join(w, "cm", "out", "ceiling_scale01_cm.png")) == decode(os.path.join(moved, "ceiling_d1.png"))
check_cm("ceiling_scale10_cm", "ao/ceiling-scale10", 1.0, 10.0, mpb_value=0.1)
assert decode(os.path.join(w, "cm", "out", "ceiling_scale10_cm.png")) == decode(os.path.join(moved, "ceiling_d1.png"))
print("ok: METRIC centimetre/0.1 scale AO distance conversion and parent/object scale overlay match world BU controls")
PY

rm -f "$DELIVERY/out_fail/sentinel.png"
sha256sum -c "$WORK/source.sha256" >/dev/null
sha256sum -c "$WORK/delivery.sha256" >/dev/null
[[ -z "$(find "$DELIVERY/out_fail" -type f)" ]] || fail "AO failure outputs wrote files"
if [[ -n ${BK:-} ]]; then
  python3 "$ROOT/tests/bake.py" "$DELIVERY/ao_delivery.blend" "$WORK/ceiling_d1.json.result" "$MOVED/ceiling_d1.png"
fi
log "PASS: all static self-baked AO checks passed"
