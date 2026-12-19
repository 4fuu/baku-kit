#!/usr/bin/env bash
# Tangent-space normal and high-to-low projection first sample regression tests
# on Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. Needs python3, jq and ImageMagick
# 6-compatible `convert`. Covers static evaluated target/source meshes, shared
# target UV and unexpanded EMIT occupancy, independent tangent-normal direction
# checks after external PNG decode on normal/rotated/mirrored UV islands over a
# slanted convex ridge, positive/negative green convention, source binding,
# cage/range binding, empty/backface/neighbor projection failures, shape-key and
# modifier rejection, failure-safe output, delivery-copy isolation and reopen.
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
mkdir -p "$RT" "$SOURCE" "$DELIVERY/out" "$DELIVERY/out_fail" "$MOVED"
export BAKU_GPU=0

S_BUILD="bkn-build-$$"
S_MAIN="bkn-main-$$"
S_REOPEN="bkn-reopen-$$"
SESSIONS="$S_BUILD $S_MAIN $S_REOPEN"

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

proj = res["report"]["projection"]
assert proj["passed"] is True
assert proj["binding"] == {"target_part": "fixture/normal-low", "source_part": "fixture/normal-high", "cage_extrusion": 1.2, "max_ray_distance": 1.2}
c = proj["counts"]
assert c == {"total_rays": 8568, "valid_source_hits": 8568, "empty_rays": 0, "source_backface_hits": 0, "neighbor_wrong_hits": 0}, c
assert proj["alpha_evidence"]["used_for_source_hits"] is False
ao = proj["alpha_occupancy"]
assert ao["used_for_source_hits"] is False and ao["all_expected_cells_have_alpha"] is True
assert ao["expected_pixels"] == ao["actual_hit_pixels"] == 9048 and ao["source"].find("EMIT") != -1
assert len(proj["groups"]) == 3 and all(g["valid_source_hits"] == 2856 and g["total_rays"] == 2856 for g in proj["groups"])
assert any(o["id"] == "fixture/neigh-block" for o in proj["neighbor_objects"])

normal = res["report"]["normal"]
assert normal["normal_space"] == "TANGENT" and normal["green_channel"] == "pos_y"
assert "pos_y" in normal["green_axis_convention"] and "OpenGL" in normal["green_axis_convention"]
assert normal["baku_flags"] == {"normal_space": "TANGENT", "normal_r": "POS_X", "normal_g": "POS_Y", "normal_b": "POS_Z"}
assert normal["encoding"]["color_space"] == "Non-Color" and normal["encoding"]["transfer"].find("none") != -1
nv = normal["verification"]
assert nv["passed"] is True and nv["checked_samples"] == 12 and nv["mismatch_count"] == 0
assert nv["max_abs_channel_error"] < 0.001, nv["max_abs_channel_error"]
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
    i = (y * R + x) * 4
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
        i = (y * R + x) * 4
        assert raw_neg[i + 3] == 255
        if any(u0 < (x + 0.5) / R < u1 and v0 < (y + 0.5) / R < v1 for u0, v0, u1, v1 in island_rects.values()):
            pos = list(raw[i:i + 3])
            neg = list(raw_neg[i:i + 3])
            assert abs(neg[0] - pos[0]) <= 1 and abs(neg[2] - pos[2]) <= 1, (x, y, pos, neg)
            assert abs(neg[1] - (255 - pos[1])) <= 1, (x, y, pos, neg)
print("ok: normal directions independently decoded from moved PNGs; mirror/rotated/slanted ridge and pos/neg Y green verified")
PY

# ---------------------------------------------------------------------------
# 2. Projection failure controls: empty, range, backface, neighbor, alpha full
# ---------------------------------------------------------------------------
log "2. Projection failure controls: empty/range/backface/neighbor with full target occupancy"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/miss-low\",\"source_part\":\"fixture/miss-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/miss.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/miss.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":64,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/range.png\",\"cage_extrusion\":1.2,\"max_ray_distance\":0.2}" "$WORK/range.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/back-low\",\"source_part\":\"fixture/back-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/back.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/back.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/neigh-low\",\"source_part\":\"fixture/neigh-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/neigh.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/neigh.json"

# ---------------------------------------------------------------------------
# 3. Shared static/UV failure controls and option checks
# ---------------------------------------------------------------------------
log "3. Static shape-key/modifier and shared UV/option failure controls"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/shape-target-low\",\"source_part\":\"fixture/shape-target-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shape_target.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shape_target.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/shape-source-low\",\"source_part\":\"fixture/shape-source-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shape_source.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shape_source.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/mod-low\",\"source_part\":\"fixture/mod-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/mod.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/mod.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/overlap-low\",\"source_part\":\"fixture/overlap-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/overlap.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/overlap.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/bad_cage.png\",\"cage_extrusion\":0,\"max_ray_distance\":1.2}" "$WORK/bad_cage.json"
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
c = miss["error"]["details"]["projection"]["counts"]
assert c["empty_rays"] > 0 and c["valid_source_hits"] > 0 and c["source_backface_hits"] == 0 and c["neighbor_wrong_hits"] == 0, c
ao = miss["error"]["details"]["projection"]["alpha_occupancy"]
assert ao["all_expected_cells_have_alpha"] is True and ao["used_for_source_hits"] is False
assert ao["expected_pixels"] == ao["actual_hit_pixels"] == ao["raw_alpha_hit_pixels"] == 1024, ao
assert miss["error"]["details"]["projection"]["alpha_evidence"]["used_for_source_hits"] is False
assert miss["error"]["details"]["projection"]["examples"]["empty_rays"]

ran = expect_error("range", "PROJECTION_EMPTY_RAYS")
c = ran["error"]["details"]["projection"]["counts"]
assert c["empty_rays"] == c["total_rays"] and c["valid_source_hits"] == 0, c
assert ran["error"]["details"]["projection"]["alpha_occupancy"]["all_expected_cells_have_alpha"] is True
back = expect_error("back", "PROJECTION_BACKFACE_HITS")
c = back["error"]["details"]["projection"]["counts"]
assert c["source_backface_hits"] == c["total_rays"] and c["empty_rays"] == 0 and c["neighbor_wrong_hits"] == 0, c
assert back["error"]["details"]["projection"]["alpha_occupancy"]["all_expected_cells_have_alpha"] is True
ex = back["error"]["details"]["projection"]["examples"]["source_backface_hits"][0]
assert ex["category"] == "source_backface_hit" and ex["facing_dot"] >= 0, ex
neigh = expect_error("neigh", "PROJECTION_NEIGHBOR_HITS")
c = neigh["error"]["details"]["projection"]["counts"]
assert c["neighbor_wrong_hits"] == c["total_rays"] and c["empty_rays"] == 0 and c["source_backface_hits"] == 0, c
assert neigh["error"]["details"]["projection"]["alpha_occupancy"]["all_expected_cells_have_alpha"] is True
assert any(o["id"] == "fixture/neigh-block" for o in neigh["error"]["details"]["projection"]["neighbor_objects"])
ex = neigh["error"]["details"]["projection"]["examples"]["neighbor_wrong_hits"][0]
assert ex["category"] == "neighbor_wrong_hit" and ex["neighbor_part"] == "fixture/neigh-block", ex

st = expect_error("shape_target", "UNSUPPORTED_SHAPE_KEYS")
assert st["error"]["details"]["role"] == "target" and st["error"]["details"]["count"] == 2, st["error"]["details"]
assert st["error"]["details"]["reason"] == "shape_keys_present"
ss = expect_error("shape_source", "UNSUPPORTED_SHAPE_KEYS")
assert ss["error"]["details"]["role"] == "source" and ss["error"]["details"]["count"] == 2, ss["error"]["details"]
assert ss["error"]["details"]["reason"] == "shape_keys_present"
mod = expect_error("mod", "UNSUPPORTED_MODIFIER")
assert mod["error"]["details"]["role"] == "source" and mod["error"]["details"]["count"] == 1, mod["error"]["details"]
ov = expect_error("overlap", "UV_OVERLAP")
assert ov["error"]["details"]["uv"]["overlap"]["pair_count"] > 0, ov["error"]["details"]
expect_error("bad_cage", "INVALID_OPTION")
expect_error("bad_range", "INVALID_OPTION")
oe = expect_error("output_exists", "OUTPUT_EXISTS")
assert oe["error"]["details"]["phase"] == "preflight"
assert open(os.path.join(delivery, "out_fail", "sentinel.png"), "rb").read() == b"SENTINEL-NORMAL-PNG"
for name in ["miss", "range", "back", "neigh", "shape_target", "shape_source", "mod", "overlap", "bad_cage", "bad_range"]:
    assert not os.path.exists(os.path.join(delivery, "out_fail", name + ".png")), name
print("ok: projection categories / static / UV failures isolated; alpha is never source-hit evidence")
PY

run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_after_failures.json"
close_session "$S_MAIN"

# ---------------------------------------------------------------------------
# 4. Reopen delivery copy, residue and source/delivery hash checks
# ---------------------------------------------------------------------------
log "4. Reopen delivery copy, restore check and source/delivery hashes"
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
[[ -z "$(find "$DELIVERY/out_fail" -type f)" ]] || fail "failure outputs wrote files"
log "PASS: all normal/projection checks passed"
